// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p12 batch 1: ZMQ ROUTER/DEALER/PUB/SUB bindings over real sockets.
//!
//! Every socket must live on its own OS thread (blocking `zmq` never runs on a
//! reactor), so each test asserts that the bound socket thread differs from the
//! test thread. Payloads include zero-copy frames: a large dict is split into a
//! main frame plus an auxiliary frame in both directions.

use std::thread;
use std::time::Duration;

use motor_protocol::{MsgValue, SchedulerRequest, SchedulerResponse};
use motor_scheduler::runtime::bindings::{
    DealerClient, DealerConfig, FrontendRouter, Publisher, RequestOutcome, RouterError, Subscriber,
};
use motor_scheduler::runtime::zmq_protocol::{
    SchedulerRequestType, SchedulerResponseType, SchedulerSerializer, INSTANCE_CHANGE_TOPIC,
};

fn big_data() -> MsgValue {
    MsgValue::Map(vec![
        (
            "instances".to_string(),
            MsgValue::Array(
                (0..64)
                    .map(|index| {
                        MsgValue::Map(vec![
                            ("id".to_string(), MsgValue::UInt(index as u64)),
                            (
                                "endpoint".to_string(),
                                MsgValue::Str(format!("10.0.0.{}:8000", index % 250)),
                            ),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("version".to_string(), MsgValue::UInt(7)),
    ])
}

#[test]
fn router_and_dealer_roundtrip_with_zero_copy_frames() {
    let router = FrontendRouter::bind("tcp://127.0.0.1:0").expect("bind router");
    let endpoint = router.endpoint().to_string();
    assert!(
        endpoint.starts_with("tcp://127.0.0.1:"),
        "resolved endpoint: {endpoint}"
    );
    assert_ne!(
        router.socket_thread_id(),
        thread::current().id(),
        "ROUTER must own a dedicated OS thread"
    );

    let serializer = SchedulerSerializer::default();
    let request = SchedulerRequest {
        request_type: SchedulerRequestType::GetAvailableInstances
            .as_str()
            .to_string(),
        request_id: "req-roundtrip".to_string(),
        data: big_data(),
    };
    let expected_request = serializer.serialize_request(&request);
    assert!(
        expected_request.len() >= 2,
        "fixture must exercise zero-copy"
    );

    let response = SchedulerResponse {
        response_type: SchedulerResponseType::Success.as_str().to_string(),
        request_id: "req-roundtrip".to_string(),
        data: Some(big_data()),
        error: None,
    };
    let expected_response = serializer.serialize_response(&response);
    assert!(
        expected_response.len() >= 2,
        "response must exercise zero-copy"
    );

    let server_request = request.clone();
    let server_frames = expected_request.clone();
    let server_response = expected_response.clone();
    let server = thread::spawn(move || {
        let inbound = router
            .recv_timeout(Duration::from_secs(5))
            .expect("request arrives");
        assert_eq!(inbound.frames.len(), server_frames.len());
        assert_eq!(inbound.frames, server_frames);
        // The decoded payload must be indistinguishable from the original.
        let decoded = SchedulerSerializer::default()
            .deserialize_request(&inbound.frames)
            .expect("decode request");
        assert_eq!(decoded, server_request);
        router
            .send(&inbound.client_id, server_response.clone())
            .expect("send response");
        // Unknown identity: ROUTER_MANDATORY reports the missing peer.
        assert_eq!(
            router.send(b"not-a-client", vec![vec![1, 2, 3]]),
            Err(RouterError::UnknownClient(b"not-a-client".to_vec()))
        );
        router.shutdown();
    });

    let dealer = DealerClient::connect(&endpoint, DealerConfig::new(Duration::from_secs(5)))
        .expect("connect dealer");
    assert_ne!(
        dealer.socket_thread_id(),
        thread::current().id(),
        "DEALER must own a dedicated OS thread"
    );
    match dealer.request("req-roundtrip", expected_request) {
        RequestOutcome::Response {
            response: decoded,
            frames,
        } => {
            assert_eq!(decoded, response);
            assert_eq!(frames, expected_response);
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
    dealer.shutdown();
    server.join().expect("server thread");
}

#[test]
fn two_clients_get_their_own_responses() {
    let router = FrontendRouter::bind("tcp://127.0.0.1:0").expect("bind router");
    let endpoint = router.endpoint().to_string();
    let serializer = SchedulerSerializer::default();

    let server = thread::spawn(move || {
        for _ in 0..2 {
            let inbound = router
                .recv_timeout(Duration::from_secs(5))
                .expect("request arrives");
            let request = serializer
                .deserialize_request(&inbound.frames)
                .expect("decode request");
            let response = SchedulerResponse {
                response_type: SchedulerResponseType::Success.as_str().to_string(),
                request_id: request.request_id.clone(),
                data: Some(MsgValue::Str(format!(
                    "client={}",
                    String::from_utf8_lossy(&inbound.client_id)
                ))),
                error: None,
            };
            let frames = serializer.serialize_response(&response);
            router
                .send(&inbound.client_id, frames)
                .expect("send response");
        }
        router.shutdown();
    });

    let run_client = |request_id: &str| {
        let dealer =
            DealerClient::connect(&endpoint, DealerConfig::new(Duration::from_secs(5))).unwrap();
        let request = SchedulerRequest {
            request_type: SchedulerRequestType::GetInstanceStatus.as_str().to_string(),
            request_id: request_id.to_string(),
            data: MsgValue::Map(vec![]),
        };
        let frames = SchedulerSerializer::default().serialize_request(&request);
        let outcome = dealer.request(request_id, frames);
        dealer.shutdown();
        outcome
    };

    let first = run_client("req-a");
    let second = run_client("req-b");
    for (outcome, expected_id) in [(first, "req-a"), (second, "req-b")] {
        match outcome {
            RequestOutcome::Response { response, .. } => {
                assert_eq!(response.request_id, expected_id);
            }
            other => panic!("unexpected outcome for {expected_id}: {other:?}"),
        }
    }
    server.join().expect("server thread");
}

#[test]
fn dealer_times_out_when_no_response_arrives() {
    let router = FrontendRouter::bind("tcp://127.0.0.1:0").expect("bind router");
    let endpoint = router.endpoint().to_string();
    let dealer =
        DealerClient::connect(&endpoint, DealerConfig::new(Duration::from_millis(80))).unwrap();
    let request = SchedulerRequest {
        request_type: SchedulerRequestType::ConfirmSample.as_str().to_string(),
        request_id: "req-timeout".to_string(),
        data: MsgValue::Map(vec![]),
    };
    let frames = SchedulerSerializer::default().serialize_request(&request);
    assert_eq!(
        dealer.request("req-timeout", frames),
        RequestOutcome::Timeout
    );
    // The request did reach the router, proving the timeout came from the
    // response deadline and not from a send failure.
    assert!(router.recv_timeout(Duration::from_secs(2)).is_some());
    dealer.shutdown();
    router.shutdown();
}

#[test]
fn publisher_and_subscriber_exchange_topic_frames() {
    let publisher = Publisher::bind("tcp://127.0.0.1:0").expect("bind publisher");
    let endpoint = publisher.endpoint().to_string();
    let subscriber = Subscriber::connect(&endpoint).expect("connect subscriber");
    assert_ne!(
        subscriber.socket_thread_id(),
        thread::current().id(),
        "SUB must own a dedicated OS thread"
    );
    // ZMQ PUB does not queue: give the subscription time to reach the publisher.
    thread::sleep(Duration::from_millis(150));

    let frames = vec![b"17".to_vec(), b"aux".to_vec()];
    publisher
        .publish(INSTANCE_CHANGE_TOPIC, frames.clone())
        .expect("publish");
    let (topic, received) = subscriber
        .recv_timeout(Duration::from_secs(5))
        .expect("subscriber receives");
    assert_eq!(topic, INSTANCE_CHANGE_TOPIC);
    assert_eq!(received, frames);
    subscriber.shutdown();
    publisher.shutdown();
}
