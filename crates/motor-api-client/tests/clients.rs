// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FITNESS FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `cargo test -p motor-api-client`: transport/encoding contracts for the
//! conductor, controller and engine FT clients over a recording transport.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use motor_api_client::{
    ApiError, ApiTransport, ConductorClient, ControllerClient, EngineFtApplyError, EngineFtClient,
    FtError, ENGINE_FT_TIMEOUT, FT_APPLY_PATH, FT_STATUS_PATH, MSGPACK_CONTENT_TYPE,
};
use motor_protocol::msg::{decode_msgvalue, encode_msgvalue, MsgValue};
use motor_rt::http::{
    ConnectionMode, HttpError, HttpRequest, HttpResponse, HttpStatusError, HttpTransport,
    SafeHttpsClient,
};

#[derive(Clone, Default)]
struct Recorder {
    requests: Arc<Mutex<Vec<HttpRequest>>>,
    responses: Arc<Mutex<VecDeque<HttpResponse>>>,
}

impl Recorder {
    fn push(&self, status: u16, content_type: &str, body: Vec<u8>) {
        self.responses
            .lock()
            .expect("lock")
            .push_back(HttpResponse {
                status,
                headers: vec![("Content-Type".to_string(), content_type.to_string())],
                body,
            });
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().expect("lock").clone()
    }
}

impl HttpTransport for Recorder {
    fn execute(
        &self,
        request: &HttpRequest,
        _timeout: Duration,
    ) -> Result<HttpResponse, HttpError> {
        self.requests.lock().expect("lock").push(request.clone());
        self.responses
            .lock()
            .expect("lock")
            .pop_front()
            .ok_or_else(|| HttpError::Protocol("no canned response".to_string()))
    }
}

fn transport(recorder: &Recorder, address: &str) -> ApiTransport<Recorder> {
    let client = SafeHttpsClient::with_transport(
        address,
        "http",
        None,
        ConnectionMode::Short,
        Duration::from_secs(1),
        Vec::new(),
        recorder.clone(),
    )
    .expect("client");
    ApiTransport::new(client)
}

#[test]
fn conductor_query_posts_msgpack_and_decodes_the_response() {
    let recorder = Recorder::default();
    let response = MsgValue::Map(vec![(
        "default".to_string(),
        MsgValue::Map(vec![(
            "vllm-prefill-1".to_string(),
            MsgValue::Map(vec![
                ("longest_matched".to_string(), MsgValue::UInt(7)),
                ("DP".to_string(), MsgValue::UInt(0)),
            ]),
        )]),
    )]);
    recorder.push(200, MSGPACK_CONTENT_TYPE, encode_msgvalue(&response));
    let client = ConductorClient::new(transport(&recorder, "10.0.0.1:8000"));
    let result = client
        .query("model-a", 128, &[1, 2, 3], Some("tenant-9"))
        .expect("query");
    assert_eq!(result.content_type, MSGPACK_CONTENT_TYPE);
    assert_eq!(
        result.payload["default"]["vllm-prefill-1"]["longest_matched"],
        7
    );
    assert_eq!(result.payload["default"]["vllm-prefill-1"]["DP"], 0);

    let requests = recorder.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].target, "/query");
    assert_eq!(
        requests[0].header("Content-Type"),
        Some(MSGPACK_CONTENT_TYPE)
    );
    assert_eq!(requests[0].header("Accept"), Some(MSGPACK_CONTENT_TYPE));
    let decoded = decode_msgvalue(&requests[0].body).expect("msgpack request");
    let entries = decoded.as_map().expect("map");
    let field = |name: &str| {
        entries
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
            .expect(name)
    };
    assert_eq!(field("model"), MsgValue::Str("model-a".to_string()));
    assert_eq!(field("block_size"), MsgValue::UInt(128));
    assert_eq!(field("tenant_id"), MsgValue::Str("tenant-9".to_string()));
    assert_eq!(
        field("token_ids"),
        MsgValue::Array(vec![
            MsgValue::UInt(1),
            MsgValue::UInt(2),
            MsgValue::UInt(3)
        ])
    );
}

#[test]
fn conductor_query_honours_a_json_response() {
    let recorder = Recorder::default();
    recorder.push(
        200,
        "application/json",
        br#"{"default":{"inst":{}}}"#.to_vec(),
    );
    let client = ConductorClient::new(transport(&recorder, "10.0.0.1:8000"));
    let result = client.query("m", 1, &[], None).expect("query");
    assert_eq!(result.content_type, "application/json");
    assert_eq!(result.payload["default"]["inst"], serde_json::json!({}));
}

#[test]
fn conductor_register_and_refresh_post_json() {
    let recorder = Recorder::default();
    recorder.push(200, "application/json", b"{}".to_vec());
    recorder.push(200, "application/json", b"{}".to_vec());
    let client = ConductorClient::new(transport(&recorder, "10.0.0.1:8000"));
    let body = serde_json::json!({"instances": [1, 2]});
    client.register(&body).expect("register");
    client.refresh_instances(&body).expect("refresh");
    let requests = recorder.requests();
    assert_eq!(requests[0].target, "/register");
    assert_eq!(requests[1].target, "/instances/refresh");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&requests[0].body).expect("json"),
        body
    );
}

#[test]
fn controller_health_gets_the_health_endpoint() {
    let recorder = Recorder::default();
    recorder.push(200, "application/json", br#"{"status":"ok"}"#.to_vec());
    let client = ControllerClient::new(transport(&recorder, "10.0.0.2:1025"));
    let health = client.health().expect("health");
    assert_eq!(health["status"], "ok");
    let requests = recorder.requests();
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].target, "/health");
}

#[test]
fn engine_ft_status_404_maps_to_unsupported() {
    let recorder = Recorder::default();
    recorder.push(404, "application/json", br#"{"error":"no api"}"#.to_vec());
    let client = EngineFtClient::new(transport(&recorder, "10.0.0.3:9000"), 7);
    match client.status() {
        Err(FtError::Unsupported(error)) => {
            assert_eq!(error.engine_id, 7);
            assert!(error.to_string().contains("HTTP 404"));
        }
        other => panic!("expected unsupported, got {other:?}"),
    }
    assert_eq!(recorder.requests()[0].target, FT_STATUS_PATH);
}

#[test]
fn engine_ft_entry_selects_the_matching_rank() {
    let recorder = Recorder::default();
    recorder.push(
        200,
        "application/json",
        br#"{"engines":[{"id":6,"state":"ok"},{"id":7,"state":"failed"}]}"#.to_vec(),
    );
    let client = EngineFtClient::new(transport(&recorder, "10.0.0.3:9000"), 7);
    let entry = client.entry().expect("entry");
    assert_eq!(entry["state"], "failed");
}

#[test]
fn engine_ft_apply_accepts_202_and_rejects_other_statuses() {
    let recorder = Recorder::default();
    recorder.push(202, "application/json", br#"{"accepted":true}"#.to_vec());
    let client = EngineFtClient::new(transport(&recorder, "10.0.0.3:9000"), 7);
    let accepted = client
        .apply("retry", Some(&serde_json::json!({"rank": 1})), "req-1")
        .expect("apply");
    assert_eq!(accepted["accepted"], true);
    let requests = recorder.requests();
    assert_eq!(requests[0].target, FT_APPLY_PATH);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&requests[0].body).expect("json"),
        serde_json::json!({"instruction": "retry", "params": {"rank": 1}, "request_id": "req-1"})
    );

    let recorder = Recorder::default();
    recorder.push(500, "application/json", br#"{"error":"boom"}"#.to_vec());
    let client = EngineFtClient::new(transport(&recorder, "10.0.0.3:9000"), 9);
    match client.apply("scale_down", None, "") {
        Err(FtError::Apply(EngineFtApplyError {
            engine_id,
            status_code,
        })) => {
            assert_eq!(engine_id, 9);
            assert_eq!(status_code, 500);
        }
        other => panic!("expected apply rejection, got {other:?}"),
    }
}

#[test]
fn engine_ft_rejects_unknown_instructions_without_a_request() {
    let recorder = Recorder::default();
    let client = EngineFtClient::new(transport(&recorder, "10.0.0.3:9000"), 1);
    match client.apply("restart", None, "") {
        Err(FtError::Api(ApiError::InvalidArgument(message))) => {
            assert!(message.contains("unsupported engine FT instruction"));
        }
        other => panic!("expected an argument error, got {other:?}"),
    }
    assert!(recorder.requests().is_empty());
}

#[test]
fn transport_errors_are_preserved_and_statuses_carry_the_code() {
    let recorder = Recorder::default();
    recorder.push(503, "application/json", br#"{"error":"down"}"#.to_vec());
    let client = ControllerClient::new(transport(&recorder, "10.0.0.2:1025"));
    match client.health() {
        Err(ApiError::Status(HttpStatusError {
            status_code,
            message,
        })) => {
            assert_eq!(status_code, 503);
            assert_eq!(message, "http response error 503, down");
        }
        other => panic!("expected a status error, got {other:?}"),
    }
}

#[test]
fn constants_match_the_python_reference() {
    assert_eq!(FT_STATUS_PATH, "/v1/fault_tolerance/status");
    assert_eq!(FT_APPLY_PATH, "/v1/fault_tolerance/apply");
    assert_eq!(ENGINE_FT_TIMEOUT, Duration::from_secs(5));
    assert_eq!(MSGPACK_CONTENT_TYPE, "application/msgpack");
}
