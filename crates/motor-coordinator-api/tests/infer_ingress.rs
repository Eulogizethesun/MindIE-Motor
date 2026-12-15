// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p18 inference ingress (`infer` service).
//!
//! The fake engine is an external system double: it records the exact leg the
//! coordinator sends and returns a canned engine response. Everything under
//! test is the coordinator side (validation, selection, leg construction and
//! client-facing shaping).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use motor_coordinator_api::http::{Request, ServerResponse};
use motor_coordinator_api::infer::engine::{
    EngineResponse, EngineStream, EngineTransport, EngineTransportError,
};
use motor_coordinator_api::infer::{
    InferenceService, InferenceSettings, SchedulerView, StaticScheduler,
};
use motor_types::{Endpoint, Instance, Workload};
use serde_json::{json, Map, Value};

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

fn instance(
    id: i64,
    role: &str,
    engine: &str,
    capabilities: &[&str],
    endpoint_port: &str,
) -> Instance {
    let mut pods: BTreeMap<String, BTreeMap<i64, Endpoint>> = BTreeMap::new();
    let mut by_id = BTreeMap::new();
    by_id.insert(0, endpoint(0, "127.0.0.1", endpoint_port));
    pods.insert("127.0.0.1".to_string(), by_id);
    Instance {
        job_name: format!("job-{id}"),
        model_name: "motor-p18-fake".to_string(),
        engine_type: Some(engine.to_string()),
        dispatch_capabilities: capabilities.iter().map(|c| (*c).to_string()).collect(),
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

fn service<E>(
    instances: Vec<Instance>,
    engine: Arc<E>,
    metaserver: Option<&str>,
) -> InferenceService
where
    E: EngineTransport + 'static,
{
    let mut model = Map::new();
    model.insert("id".to_string(), json!("motor-p18-fake"));
    model.insert("object".to_string(), json!("model"));
    // `metaserver` is the advertised `host:port`; `None` means the sidecar is
    // disabled (`worker_metaserver_base_port == 0` or a failed bind).
    let (metaserver_host, worker_metaserver_port) = match metaserver {
        Some(address) => {
            let (host, port) = address.rsplit_once(':').expect("host:port");
            (
                host.to_string(),
                Some(port.parse::<i64>().expect("metaserver port")),
            )
        }
        None => (InferenceSettings::default().metaserver_host, None),
    };
    let settings = InferenceSettings {
        model: Some(model),
        hybrid_deploy: false,
        fallback_enabled: true,
        infer_timeout: Duration::from_secs(5),
        metaserver_host,
        worker_metaserver_port,
        created: 1,
        ..InferenceSettings::default()
    };
    InferenceService::new(
        settings,
        Arc::new(StaticScheduler::new(SchedulerView::with_blocked(
            instances,
            BTreeSet::<i64>::new(),
        ))),
        engine,
    )
}

fn request(method: &str, path: &str, body: Option<&Value>) -> Request {
    Request {
        method: method.to_string(),
        path: path.to_string(),
        query_string: String::new(),
        query: BTreeMap::new(),
        headers: BTreeMap::new(),
        body: body.map_or_else(Vec::new, |value| serde_json::to_vec(value).expect("body")),
    }
}

fn chat_body() -> Value {
    json!({
        "model": "motor-p18-fake",
        "messages": [{"role": "user", "content": "Reply with OK."}],
        "max_tokens": 8
    })
}

fn response_json(response: &motor_coordinator_api::http::Response) -> Value {
    serde_json::from_slice(&response.body).expect("response body is JSON")
}

#[test]
fn models_requires_aigw_configuration() {
    let engine = Arc::new(FakeEngine::new(200, json!({})));
    let settings = InferenceSettings {
        model: None,
        ..InferenceSettings::default()
    };
    let service = InferenceService::new(settings, Arc::new(StaticScheduler::default()), engine);
    let response = service.handle(&request("GET", "/v1/models", None));
    assert_eq!(response.status, 503);
    assert_eq!(
        response_json(&response)["detail"],
        "AIGW model configuration is not available. Please configure aigw in user_config.json."
    );
}

#[test]
fn models_reports_live_pd_counts() {
    let engine = Arc::new(FakeEngine::new(200, json!({})));
    let service = service(
        vec![
            instance(1, "prefill", "vllm", &[], "19011"),
            instance(2, "decode", "vllm", &[], "19012"),
            instance(3, "decode", "vllm", &[], "19013"),
        ],
        engine,
        None,
    );
    let response = service.handle(&request("GET", "/v1/models", None));
    assert_eq!(response.status, 200);
    let body = response_json(&response);
    assert_eq!(body["object"], "list");
    assert_eq!(body["data"][0]["id"], "motor-p18-fake");
    assert_eq!(body["data"][0]["p_instances_num"], 1);
    assert_eq!(body["data"][0]["d_instances_num"], 2);
}

#[test]
fn hybrid_union_forwards_the_client_body_and_adapts_completion_to_chat() {
    let completion = json!({
        "id": "cmpl-1",
        "object": "text_completion",
        "model": "motor-p18-fake",
        "choices": [{
            "index": 0,
            "text": "OK",
            "token_ids": [7, 8],
            "stop_reason": "stop"
        }],
        "usage": {"prompt_tokens": 2, "completion_tokens": 1, "total_tokens": 3}
    });
    let engine = Arc::new(FakeEngine::new(200, completion));
    let service = service(
        vec![instance(1, "union", "vllm", &[], "19021")],
        Arc::clone(&engine),
        None,
    );
    let response = service.handle(&request("POST", "/v1/chat/completions", Some(&chat_body())));
    assert_eq!(response.status, 200);
    let calls = engine.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "127.0.0.1:19021");
    assert_eq!(calls[0].1, "/v1/chat/completions");
    assert_eq!(calls[0].2, chat_body());

    let body = response_json(&response);
    assert_eq!(body["object"], "chat.completion");
    assert_eq!(body["choices"][0]["message"]["content"], "OK");
    assert!(body["choices"][0].get("token_ids").is_none());
}

#[test]
fn client_return_token_ids_keeps_the_token_ids() {
    let completion = json!({
        "id": "cmpl-2",
        "object": "text_completion",
        "choices": [{"index": 0, "text": "OK", "token_ids": [7, 8]}]
    });
    let engine = Arc::new(FakeEngine::new(200, completion));
    let service = service(
        vec![instance(1, "union", "vllm", &[], "19031")],
        engine,
        None,
    );
    let mut body = chat_body();
    body["return_token_ids"] = json!(true);
    let response = service.handle(&request("POST", "/v1/chat/completions", Some(&body)));
    assert_eq!(response.status, 200);
    assert_eq!(
        response_json(&response)["choices"][0]["token_ids"],
        json!([7, 8])
    );
}

#[test]
fn trigger_dispatch_uses_the_decode_leg_and_strips_internal_fields() {
    let decode_reply = json!({
        "id": "chatcmpl-3",
        "object": "chat.completion",
        "model": "motor-p18-fake",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "OK"}}],
        "kv_transfer_params": {"handoff": "ticket"}
    });
    let engine = Arc::new(FakeEngine::new(200, decode_reply));
    let service = service(
        vec![
            instance(1, "prefill", "vllm", &["concurrent_engine_sync"], "19041"),
            instance(2, "decode", "vllm", &["concurrent_engine_sync"], "19042"),
        ],
        Arc::clone(&engine),
        Some("127.0.0.1:19043"),
    );
    let response = service.handle(&request("POST", "/v1/chat/completions", Some(&chat_body())));
    assert_eq!(response.status, 200);
    let calls = engine.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "127.0.0.1:19042");
    assert_eq!(calls[0].1, "v1/chat/completions");
    let leg = &calls[0].2;
    assert_eq!(leg["model"], "motor-p18-fake");
    assert_eq!(
        leg["kv_transfer_params"]["metaserver"],
        "http://127.0.0.1:19043/v1/metaserver?attempt=1"
    );
    assert_eq!(leg["kv_transfer_params"]["do_remote_prefill"], true);
    assert_eq!(leg["kv_transfer_params"]["do_remote_decode"], false);
    assert!(leg["request_id"].as_str().is_some_and(|id| !id.is_empty()));

    let body = response_json(&response);
    assert!(body.get("kv_transfer_params").is_none());
    assert_eq!(body["choices"][0]["message"]["content"], "OK");
}

#[test]
fn trigger_without_metaserver_address_is_503() {
    let engine = Arc::new(FakeEngine::new(200, json!({})));
    let service = service(
        vec![
            instance(1, "prefill", "vllm", &["concurrent_engine_sync"], "19051"),
            instance(2, "decode", "vllm", &["concurrent_engine_sync"], "19052"),
        ],
        engine,
        None,
    );
    let response = service.handle(&request("POST", "/v1/chat/completions", Some(&chat_body())));
    assert_eq!(response.status, 503);
    assert_eq!(
        response_json(&response)["detail"],
        "layerwise/trigger PD requires inference_workers_config.worker_metaserver_base_port > 0"
    );
}

#[test]
fn trigger_with_wildcard_callback_host_is_503() {
    let engine = Arc::new(FakeEngine::new(200, json!({})));
    let service = service(
        vec![
            instance(1, "prefill", "vllm", &["concurrent_engine_sync"], "19055"),
            instance(2, "decode", "vllm", &["concurrent_engine_sync"], "19056"),
        ],
        engine,
        Some("0.0.0.0:19057"),
    );
    let response = service.handle(&request("POST", "/v1/chat/completions", Some(&chat_body())));
    assert_eq!(response.status, 503);
    assert_eq!(
        response_json(&response)["detail"],
        "Trigger metaserver requires POD_IP or a concrete coordinator_api_host"
    );
}

#[test]
fn mixed_trigger_and_handoff_instances_are_rejected() {
    let engine = Arc::new(FakeEngine::new(200, json!({})));
    let service = service(
        vec![
            instance(1, "prefill", "vllm", &["concurrent_engine_sync"], "19061"),
            instance(2, "decode", "vllm", &["concurrent_engine_sync"], "19062"),
            instance(3, "decode", "vllm", &["prefill_handoff_decode"], "19063"),
        ],
        engine,
        Some("127.0.0.1:19064"),
    );
    let response = service.handle(&request("POST", "/v1/chat/completions", Some(&chat_body())));
    assert_eq!(response.status, 503);
    assert_eq!(
        response_json(&response)["detail"],
        "Mixed vLLM handoff and layerwise/trigger P/D instances are not supported"
    );
}

#[test]
fn availability_gate_rejects_an_empty_topology() {
    let engine = Arc::new(FakeEngine::new(200, json!({})));
    let service = service(Vec::new(), engine, None);
    let response = service.handle(&request("POST", "/v1/chat/completions", Some(&chat_body())));
    assert_eq!(response.status, 503);
    assert_eq!(
        response_json(&response)["detail"],
        "Service is not available"
    );
}

#[test]
fn validation_errors_are_400_with_fastapi_detail_bodies() {
    let engine = Arc::new(FakeEngine::new(200, json!({})));
    let service = service(
        vec![instance(1, "union", "vllm", &[], "19071")],
        engine,
        None,
    );
    let response = service.handle(&request(
        "POST",
        "/v1/chat/completions",
        Some(&json!({"messages": [{"role": "user", "content": "hi"}]})),
    ));
    assert_eq!(response.status, 400);
    assert_eq!(
        response_json(&response)["detail"],
        "Missing required field: model"
    );
}

#[test]
fn upstream_status_is_forwarded_verbatim() {
    let engine = Arc::new(FakeEngine::new(
        429,
        json!({"error": {"message": "busy", "type": "rate_limit", "code": 429}}),
    ));
    let service = service(
        vec![instance(1, "union", "vllm", &[], "19081")],
        engine,
        None,
    );
    let response = service.handle(&request("POST", "/v1/completions", Some(&chat_body())));
    assert_eq!(response.status, 429);
    assert_eq!(response_json(&response)["error"]["message"], "busy");
}

#[test]
fn unknown_route_is_404_and_wrong_method_is_405() {
    let engine = Arc::new(FakeEngine::new(200, json!({})));
    let service = service(
        vec![instance(1, "union", "vllm", &[], "19091")],
        engine,
        None,
    );
    assert_eq!(service.handle(&request("GET", "/nope", None)).status, 404);
    assert_eq!(
        service
            .handle(&request("GET", "/v1/chat/completions", None))
            .status,
        405
    );
}

#[test]
fn hybrid_role_falls_back_to_decode_colocation() {
    let engine = Arc::new(FakeEngine::new(
        200,
        json!({"id": "chatcmpl-9", "object": "chat.completion", "choices": []}),
    ));
    let service = service(
        vec![instance(
            5,
            "decode",
            "vllm",
            &["decode_colocation"],
            "19101",
        )],
        Arc::clone(&engine),
        None,
    );
    let response = service.handle(&request("POST", "/v1/chat/completions", Some(&chat_body())));
    assert_eq!(response.status, 200);
    assert_eq!(engine.calls()[0].0, "127.0.0.1:19101");
}

// --- p21 inference-plane route delivery -------------------------------------

fn responses_body() -> Value {
    json!({
        "model": "motor-p18-fake",
        "input": [{"role": "user", "content": "Reply with OK."}]
    })
}

fn anthropic_body() -> Value {
    json!({
        "model": "motor-p18-fake",
        "messages": [{"role": "user", "content": "Reply with OK."}],
        "max_tokens": 8
    })
}

fn agent_service() -> InferenceService {
    let settings = InferenceSettings {
        agent_status_enabled: true,
        agent_status_session_ttl_s: 3600,
        agent_status_max_sessions: 64,
        ..InferenceSettings::default()
    };
    InferenceService::new(
        settings,
        Arc::new(StaticScheduler::default()),
        Arc::new(FakeEngine::new(200, json!({}))),
    )
}

fn request_with_query(method: &str, path: &str, query: &str, body: Option<&Value>) -> Request {
    let mut request = request(method, path, body);
    request.query_string = query.to_string();
    request.query = motor_coordinator_api::http::parse_query(query);
    request
}

fn agent_event(session_id: &str, state: &str) -> Value {
    json!({
        "session": {"session_id": session_id},
        "agent_status": {"state": state}
    })
}

#[test]
fn responses_route_forwards_the_validated_body() {
    let engine = Arc::new(FakeEngine::new(
        200,
        json!({"id": "resp_1", "object": "response", "choices": []}),
    ));
    let service = service(
        vec![instance(1, "union", "vllm", &[], "19061")],
        Arc::clone(&engine),
        None,
    );
    let response = service.handle(&request("POST", "/v1/responses", Some(&responses_body())));
    assert_eq!(response.status, 200);
    let calls = engine.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1, "/v1/responses");
    assert_eq!(calls[0].2, responses_body());
}

#[test]
fn responses_route_rejects_missing_input_before_dispatch() {
    let engine = Arc::new(FakeEngine::new(200, json!({})));
    let service = service(
        vec![instance(1, "union", "vllm", &[], "19062")],
        Arc::clone(&engine),
        None,
    );
    let response = service.handle(&request(
        "POST",
        "/v1/responses",
        Some(&json!({"model": "motor-p18-fake"})),
    ));
    assert_eq!(response.status, 400);
    assert_eq!(
        response_json(&response)["detail"],
        "Missing required field: input"
    );
    assert!(engine.calls().is_empty());
}

#[test]
fn anthropic_messages_requires_max_tokens() {
    let engine = Arc::new(FakeEngine::new(200, json!({})));
    let service = service(
        vec![instance(1, "union", "vllm", &[], "19063")],
        Arc::clone(&engine),
        None,
    );
    let mut body = anthropic_body();
    body.as_object_mut().expect("object").remove("max_tokens");
    let response = service.handle(&request("POST", "/v1/messages", Some(&body)));
    assert_eq!(response.status, 400);
    assert_eq!(
        response_json(&response)["detail"],
        "Missing required field: max_tokens"
    );
    assert!(engine.calls().is_empty());
}

#[test]
fn count_tokens_does_not_require_max_tokens_and_keeps_the_api_path() {
    let engine = Arc::new(FakeEngine::new(200, json!({"input_tokens": 7})));
    let service = service(
        vec![instance(1, "union", "vllm", &[], "19064")],
        Arc::clone(&engine),
        None,
    );
    let mut body = anthropic_body();
    body.as_object_mut().expect("object").remove("max_tokens");
    let response = service.handle(&request("POST", "/v1/messages/count_tokens", Some(&body)));
    assert_eq!(response.status, 200);
    assert_eq!(engine.calls()[0].1, "/v1/messages/count_tokens");
    assert_eq!(response_json(&response)["input_tokens"], 7);
}

#[test]
fn metaserver_is_not_registered_on_the_inference_app() {
    let service = service(vec![], Arc::new(FakeEngine::new(200, json!({}))), None);
    for method in ["GET", "POST"] {
        let response = service.handle(&request(method, "/v1/metaserver", None));
        assert_eq!(
            response.status, 404,
            "{method} /v1/metaserver is unregistered"
        );
        assert_eq!(response_json(&response)["detail"], "Not Found");
    }
}

#[test]
fn agent_status_routes_are_absent_when_disabled() {
    let service = service(vec![], Arc::new(FakeEngine::new(200, json!({}))), None);
    for (method, body) in [("GET", None), ("POST", Some(agent_event("s-1", "running")))] {
        let response = service.handle(&request(method, "/agent-status", body.as_ref()));
        assert_eq!(
            response.status, 404,
            "{method} /agent-status is unregistered"
        );
    }
}

#[test]
fn agent_status_report_and_query_round_trip() {
    let service = agent_service();
    let response = service.handle(&request(
        "POST",
        "/agent-status",
        Some(&agent_event("s-round", "running")),
    ));
    assert_eq!(response.status, 200);
    assert_eq!(
        String::from_utf8(response.body).expect("utf-8"),
        r#"{"status":"ok","applied":true,"reason":"applied","state":"running","previous_state":null}"#
    );

    let finalize = service.handle(&request(
        "POST",
        "/agent-status",
        Some(&agent_event("s-round", "finalize")),
    ));
    assert_eq!(finalize.status, 200);
    assert_eq!(response_json(&finalize)["previous_state"], json!("running"));

    let query = service.handle(&request_with_query(
        "GET",
        "/agent-status",
        "session_id=s-round",
        None,
    ));
    assert_eq!(query.status, 200);
    let body = response_json(&query);
    assert_eq!(body["state"], "finalize");
    assert_eq!(body["transition_count"], 2);
    assert_eq!(body["epoch"], 0);
}

#[test]
fn agent_status_invalid_hint_is_200_but_not_applied() {
    let service = agent_service();
    let event = json!({
        "session": {"session_id": "s-invalid"},
        "agent_status": {"state": "nope"}
    });
    let response = service.handle(&request("POST", "/agent-status", Some(&event)));
    assert_eq!(response.status, 200);
    assert_eq!(
        String::from_utf8(response.body).expect("utf-8"),
        r#"{"status":"ok","applied":false,"reason":"invalid_agent_status"}"#
    );
    let query = service.handle(&request_with_query(
        "GET",
        "/agent-status",
        "session_id=s-invalid",
        None,
    ));
    assert_eq!(query.status, 404);
}

#[test]
fn agent_status_structural_errors_are_400() {
    let service = agent_service();
    for (body, detail) in [
        (
            json!({"agent_status": {"state": "running"}}),
            "Both 'session' and 'agent_status' must be JSON objects",
        ),
        (
            json!({"session": {}, "agent_status": {"state": "running"}}),
            "session.session_id is required",
        ),
        (
            json!({"session": {"session_id": "s"}, "agent_status": "running"}),
            "Both 'session' and 'agent_status' must be JSON objects",
        ),
    ] {
        let response = service.handle(&request("POST", "/agent-status", Some(&body)));
        assert_eq!(response.status, 400, "{body}");
        assert_eq!(response_json(&response)["detail"], detail);
    }
    let missing_query = service.handle(&request("GET", "/agent-status", None));
    assert_eq!(missing_query.status, 400);
    assert_eq!(
        response_json(&missing_query)["detail"],
        "session_id query parameter is required"
    );
}

/// Engine double whose streaming leg returns a canned SSE body.
struct StreamingEngine {
    status: u16,
    body: Vec<u8>,
    seen: Mutex<Vec<Value>>,
}

impl StreamingEngine {
    fn new(status: u16, body: &[u8]) -> Self {
        Self {
            status,
            body: body.to_vec(),
            seen: Mutex::new(Vec::new()),
        }
    }
}

impl EngineTransport for StreamingEngine {
    fn post(
        &self,
        _address: &str,
        _api: &str,
        _body: Vec<u8>,
        _timeout: Duration,
    ) -> Result<EngineResponse, EngineTransportError> {
        Ok(EngineResponse {
            status: self.status,
            headers: vec![("content-type".to_string(), "application/json".to_string())],
            body: self.body.clone(),
        })
    }

    fn post_stream(
        &self,
        _address: &str,
        _api: &str,
        body: Vec<u8>,
        _timeout: Duration,
    ) -> Result<EngineStream, EngineTransportError> {
        self.seen
            .lock()
            .expect("seen")
            .push(serde_json::from_slice(&body).expect("engine body is JSON"));
        Ok(EngineStream {
            status: self.status,
            headers: vec![(
                "content-type".to_string(),
                if (200..300).contains(&self.status) {
                    "text/event-stream".to_string()
                } else {
                    "application/json".to_string()
                },
            )],
            body: Box::new(std::io::Cursor::new(self.body.clone())),
        })
    }
}

#[test]
fn streaming_request_relays_sse_and_keeps_stream_true_upstream() {
    // Frames are OpenAI-shaped JSON objects: the relay applies the same
    // per-frame token-id transform as the Python reference, which drops
    // non-JSON `data:` lines (except the final `[DONE]`).
    let sse = b"data: {\"choices\":[{\"delta\":{\"content\":\"one\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"two\"}}]}\n\ndata: [DONE]\n\n";
    let engine = Arc::new(StreamingEngine::new(200, sse));
    let service = service(
        vec![instance(1, "union", "vllm", &[], "19031")],
        Arc::clone(&engine),
        None,
    );
    let mut body = chat_body();
    body["stream"] = json!(true);

    match service.handle_server(&request("POST", "/v1/chat/completions", Some(&body))) {
        ServerResponse::Streaming(stream) => {
            assert_eq!(stream.status, 200);
            assert_eq!(stream.content_type, "text/event-stream");
            let head = String::from_utf8(stream.to_head()).expect("head utf8");
            assert!(!head.contains("content-length"), "{head}");
            let mut written = Vec::new();
            stream.write_to(&mut written).expect("relay body");
            assert!(written.ends_with(sse), "body was relayed verbatim");
        }
        ServerResponse::Fixed(response) => {
            panic!("expected a streaming response, got {}", response.status)
        }
    }

    let seen = engine.seen.lock().expect("seen");
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0]["stream"], json!(true));
    assert!(seen[0]["messages"].is_array());
}

#[test]
fn streaming_upstream_error_before_first_chunk_stays_json() {
    let engine = Arc::new(StreamingEngine::new(500, br#"{"error":"engine exploded"}"#));
    let service = service(
        vec![instance(1, "union", "vllm", &[], "19032")],
        Arc::clone(&engine),
        None,
    );
    let mut body = chat_body();
    body["stream"] = json!(true);

    match service.handle_server(&request("POST", "/v1/chat/completions", Some(&body))) {
        ServerResponse::Fixed(response) => {
            assert_eq!(response.status, 500);
            assert_eq!(response.content_type, "application/json");
        }
        ServerResponse::Streaming(_) => panic!("a pre-body upstream error must not start a stream"),
    }
}

#[test]
fn non_stream_request_keeps_the_json_path() {
    let completion = json!({
        "id": "cmpl-1",
        "object": "text_completion",
        "model": "motor-p18-fake",
        "choices": [{"index": 0, "text": "OK", "stop_reason": "stop"}],
        "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
    });
    let engine = Arc::new(FakeEngine::new(200, completion));
    let service = service(
        vec![instance(1, "union", "vllm", &[], "19033")],
        Arc::clone(&engine),
        None,
    );

    match service.handle_server(&request("POST", "/v1/chat/completions", Some(&chat_body()))) {
        ServerResponse::Fixed(response) => {
            assert_eq!(response.status, 200);
            assert_eq!(
                response_json(&response)["choices"][0]["message"]["content"],
                "OK"
            );
        }
        ServerResponse::Streaming(_) => panic!("stream=false must stay on the JSON path"),
    }
}
