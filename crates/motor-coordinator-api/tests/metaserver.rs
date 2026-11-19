// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p21 metaserver sidecar (`InferenceServer.create_metaserver_app`).
//!
//! The deterministic rejection branches are compared byte-for-byte with the
//! frozen FastAPI app; the forward leg is exercised against an external engine
//! double so the coordinator side (validation + prefill request shape) is what
//! the test asserts.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use motor_coordinator_api::http::{Request, Response};
use motor_coordinator_api::infer::engine::{EngineResponse, EngineTransport, EngineTransportError};
use motor_coordinator_api::infer::{
    MetaserverService, SchedulerView, StaticScheduler, TriggerRegistry, TriggerRequest,
};
use motor_router::json::OrderedValue;
use motor_types::{Endpoint, Instance, Workload};
use serde_json::{json, Value};

struct FakeEngine {
    calls: Mutex<Vec<(String, String, Value)>>,
    response: Mutex<EngineResponse>,
}

impl FakeEngine {
    fn new(status: u16, body: Value) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            response: Mutex::new(EngineResponse {
                status,
                headers: vec![("content-type".to_string(), "application/json".to_string())],
                body: serde_json::to_vec(&body).expect("fake body serializes"),
            }),
        }
    }

    fn calls(&self) -> Vec<(String, String, Value)> {
        self.calls.lock().expect("calls").clone()
    }
}

impl EngineTransport for FakeEngine {
    fn post(
        &self,
        address: &str,
        api: &str,
        body: Vec<u8>,
        _timeout: Duration,
    ) -> Result<EngineResponse, EngineTransportError> {
        self.calls.lock().expect("calls").push((
            address.to_string(),
            api.to_string(),
            serde_json::from_slice(&body).expect("engine body is JSON"),
        ));
        Ok(self.response.lock().expect("response").clone())
    }
}

fn endpoint(id: i64, ip: &str, port: &str) -> Endpoint {
    Endpoint {
        id,
        ip: ip.to_string(),
        business_port: port.to_string(),
        bootstrap_port: Some(9001),
        kv_events_port: None,
        kv_replay_port: None,
        status: Default::default(),
        device_infos: Vec::new(),
        hb_timestamp: 0.0,
        workload: Workload::default(),
        headless: false,
        engine_rank: None,
    }
}

fn instance(id: i64, role: &str, engine: &str) -> Instance {
    let mut pods: BTreeMap<String, BTreeMap<i64, Endpoint>> = BTreeMap::new();
    let mut by_id = BTreeMap::new();
    by_id.insert(0, endpoint(id, "127.0.0.1", "19100"));
    pods.insert("127.0.0.1".to_string(), by_id);
    Instance {
        job_name: format!("job-{id}"),
        model_name: "m".to_string(),
        engine_type: Some(engine.to_string()),
        dispatch_capabilities: vec!["concurrent_engine_sync".to_string()],
        ft_capability: Default::default(),
        id,
        role: role.to_string(),
        status: Default::default(),
        parallel_config: None,
        enable_multi_endpoints: true,
        node_managers: Vec::new(),
        endpoints: pods,
        gathered_workload: Workload::default(),
    }
}

fn service(registry: Arc<TriggerRegistry>, engine: Arc<FakeEngine>) -> MetaserverService {
    MetaserverService::new(
        registry,
        Arc::new(StaticScheduler::new(SchedulerView::with_blocked(
            vec![
                instance(1, "prefill", "vllm"),
                instance(2, "decode", "vllm"),
            ],
            BTreeSet::<i64>::new(),
        ))),
        engine,
        Duration::from_secs(5),
    )
}

fn request(method: &str, path: &str, query: &[(&str, &str)], body: Option<&[u8]>) -> Request {
    Request {
        method: method.to_string(),
        path: path.to_string(),
        query_string: String::new(),
        query: query
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect(),
        headers: BTreeMap::new(),
        body: body.map_or_else(Vec::new, <[u8]>::to_vec),
    }
}

fn text(response: &Response) -> String {
    String::from_utf8(response.body.clone()).expect("utf8 body")
}

#[test]
fn wrong_method_is_405_with_allow_header() {
    let service = service(
        Arc::new(TriggerRegistry::new()),
        Arc::new(FakeEngine::new(200, json!({}))),
    );
    for method in ["GET", "PUT", "DELETE"] {
        let response = service.handle(&request(method, "/v1/metaserver", &[], None));
        assert_eq!(response.status, 405, "{method}");
        assert_eq!(response.content_type, "application/json");
        assert_eq!(text(&response), r#"{"detail":"Method Not Allowed"}"#);
        assert_eq!(
            response.headers,
            vec![("allow".to_string(), "POST".to_string())]
        );
    }
}

#[test]
fn unknown_path_is_404() {
    let service = service(
        Arc::new(TriggerRegistry::new()),
        Arc::new(FakeEngine::new(200, json!({}))),
    );
    let response = service.handle(&request("POST", "/v1/models", &[], Some(b"{}")));
    assert_eq!(response.status, 404);
    assert_eq!(text(&response), r#"{"detail":"Not Found"}"#);
}

#[test]
fn invalid_json_is_400() {
    let service = service(
        Arc::new(TriggerRegistry::new()),
        Arc::new(FakeEngine::new(200, json!({}))),
    );
    let response = service.handle(&request("POST", "/v1/metaserver", &[], Some(b"not json")));
    assert_eq!(response.status, 400);
    assert_eq!(text(&response), r#"{"detail":"Invalid JSON format"}"#);
}

#[test]
fn empty_body_is_400() {
    let service = service(
        Arc::new(TriggerRegistry::new()),
        Arc::new(FakeEngine::new(200, json!({}))),
    );
    let response = service.handle(&request("POST", "/v1/metaserver", &[], Some(b"{}")));
    assert_eq!(response.status, 400);
    assert_eq!(text(&response), r#"{"detail":"Empty request json"}"#);
}

#[test]
fn unknown_request_is_404() {
    let service = service(
        Arc::new(TriggerRegistry::new()),
        Arc::new(FakeEngine::new(200, json!({}))),
    );
    let body = br#"{"request_id":"req#a1"}"#;
    let response = service.handle(&request(
        "POST",
        "/v1/metaserver",
        &[("attempt", "1")],
        Some(body),
    ));
    assert_eq!(response.status, 404);
    assert_eq!(text(&response), r#"{"detail":"Request ID req not found"}"#);
}

#[test]
fn registered_request_forwards_prefill_and_is_idempotent() {
    let registry = Arc::new(TriggerRegistry::new());
    let request_id = {
        let original = OrderedValue::parse_str(
            &serde_json::to_string(&json!({
                "model": "m",
                "messages": [{"role": "user", "content": "hi"}],
                "max_tokens": 8
            }))
            .expect("json"),
        )
        .expect("ordered");
        registry.insert(TriggerRequest::new("req", original, "/v1/chat/completions"));
        "req"
    };
    let engine = Arc::new(FakeEngine::new(200, json!({"prefill": "ok"})));
    let service = service(Arc::clone(&registry), Arc::clone(&engine));
    let body = format!(r#"{{"request_id":"{request_id}#a1","kv_transfer_params":{{}}}}"#);

    let response = service.handle(&request(
        "POST",
        "/v1/metaserver",
        &[("attempt", "1")],
        Some(body.as_bytes()),
    ));
    assert_eq!(response.status, 200);
    assert_eq!(text(&response), r#"{"prefill":"ok"}"#);

    let calls = engine.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "127.0.0.1:19100");
    assert_eq!(calls[0].1, "v1/chat/completions");
    assert_eq!(calls[0].2["request_id"], "req");
    assert_eq!(calls[0].2["max_tokens"], 1);
    assert_eq!(calls[0].2["min_tokens"], 1);
    assert_eq!(calls[0].2["stream"], false);
    assert_eq!(calls[0].2["kv_transfer_params"]["do_remote_decode"], true);
    assert_eq!(calls[0].2["kv_transfer_params"]["do_remote_prefill"], false);
    assert!(calls[0].2["kv_transfer_params"].get("metaserver").is_none());

    // A duplicate callback for the completed prompt is `{}` and does not send
    // a second prefill.
    let duplicate = service.handle(&request(
        "POST",
        "/v1/metaserver",
        &[("attempt", "1")],
        Some(body.as_bytes()),
    ));
    assert_eq!(duplicate.status, 200);
    assert_eq!(text(&duplicate), "{}");
    assert_eq!(engine.calls().len(), 1);
}

#[test]
fn missing_attempt_query_is_400() {
    let registry = Arc::new(TriggerRegistry::new());
    registry.insert(TriggerRequest::new(
        "req",
        OrderedValue::parse_str(r#"{"model":"m"}"#).expect("ordered"),
        "/v1/chat/completions",
    ));
    let service = service(registry, Arc::new(FakeEngine::new(200, json!({}))));
    let response = service.handle(&request(
        "POST",
        "/v1/metaserver",
        &[],
        Some(br#"{"request_id":"req#a1"}"#),
    ));
    assert_eq!(response.status, 400);
    assert_eq!(
        text(&response),
        r#"{"detail":"Missing attempt query parameter"}"#
    );
}
